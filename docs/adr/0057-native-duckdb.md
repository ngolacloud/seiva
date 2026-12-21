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

**Amended 2026-12-21: Postgres is out of scope.** This Decision first said
`httpfs` and `postgres`, and building D4 and D5 measured that the two halves
cannot both be true. There is no `postgres` feature to put a guard behind — read
in the manifests of `duckdb` 1.20001.0 and `libduckdb-sys` 1.20001.0, neither
mentions Postgres anywhere. The scanner is a **loadable** extension, so the only
road to `ATTACH … (TYPE postgres)` is `INSTALL`/`LOAD` at runtime, and that is
precisely the door D4's slice closed and locked (`autoinstall_known_extensions`
and `autoload_known_extensions` off, `lock_configuration` on) after measuring
DuckDB fetch an extension from the network mid-query, in silence.

So one of the two had to give, and the lock stays. DuckDB in Seiva reads
Parquet, CSV and stores it owns or was handed read-only; it does not reach into
another live database. The project's Postgres is read by `seiva-orm`, which is
where the transactional reads already live (D2's own note on the OLTP path says
the same). An application that genuinely needs DuckDB over Postgres can build its
own crate with its own engine — what it cannot do is get there through this one
while the configuration is locked, and that is the intended answer rather than an
oversight.

What remains of D6 is `httpfs`, behind its own feature, with a default build
enabling nothing. When it is enabled, **the host or address is checked against
`EgressPolicy` before DuckDB is told about it** — `check_url` for an `s3://` or
`https://` source and `check_ip` for a resolved address, exactly as
`seiva-mail-dns` does for an exchanger.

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

## Implementation status (2026-12-20)

**Three slices are built: the crate with the bulk engine, the read-only
invariant, and the analytical read port.** D3 and D6 are not built.

### Built

- **`seiva-duckdb`, the excluded crate (D1, D7).** One crate with one feature so
  far, `bulk`; its own `Cargo.lock`; its own CI job built through
  `--manifest-path`. A default build of it depends on `thiserror` and nothing
  else — four crates in the whole tree, no `duckdb`, no C++.
  - **The CI job asserts that bargain rather than describing it.** A step runs
    `cargo tree --edges normal` with no features and fails if `duckdb` or
    `libduckdb-sys` appears anywhere in the output. Asserted on the dependency
    graph and not on the build log, because a cached build prints no `Compiling`
    line and a log-grep would pass for the wrong reason. **The control is inside
    the step**: it then runs the same pattern over `--all-features` and fails if
    it finds *nothing*, so the check cannot pass because the pattern stopped
    matching. The pattern itself is `duckdb v[0-9]` and not a bare `duckdb`,
    because `cargo tree` prints the crate's own path on its first line and that
    path ends in `seiva-duckdb` — a looser pattern fails the step forever, for a
    reason nobody would guess from the message. Measured: 0 and 2.
  - **The compile cost, measured on this machine from cold** (22 cores, `-j 4`):
    **24 min 24 s** of wall clock, about **47 minutes of CPU**, **7.0 GB peak
    RSS**. That is the number the exclusion exists to keep out of `check`, and it
    is why the job carries `Swatinem/rust-cache` keyed to this crate alone.
  - **`default-features = false` is load-bearing, not tidiness.** The default
    feature set of `libduckdb-sys` is `capi-v1, vcpkg, pkg-config, download-lib`,
    and `download-lib = ["dep:ureq"]` puts an HTTP client with its own TLS stack —
    `ureq`, `rustls`, `ring`, `aws-lc-rs`, `aws-lc-sys` — into a crate whose
    entire job is reading local files. Measured: **160 packages with the
    defaults, 128 without.** `capi-v1` survives the cut because the `duckdb`
    crate already asks for it by name; without one of `capi-v1`/`capi-v2`,
    `libduckdb-sys` is a `compile_error!`, and the `duckdb` crate re-exports
    neither — so there is exactly one correct spelling here and this is it.
  - **The bundled build reaches no network.** `bundled` unpacks the
    `duckdb.tar.gz` the crate ships and compiles it with `cc`; the download path
    in `libduckdb-sys`'s build script is behind
    `all(not(feature = "bundled"), feature = "download-lib")`, which this crate
    satisfies neither half of. Read from the build script, not assumed.
  - **The version is spelled `1.20001` and not `1.2`.** duckdb-rs numbers its
    releases `1.2<upstream>`, so a `1.2` requirement silently means "whatever
    1.x is newest". A requirement should name the version that was tested.
- **The bulk engine (D4)** — `crates/seiva-duckdb/src/bulk.rs`. `export`
  (`COPY (query) TO`), `import` (`COPY table FROM`, appending into a table the
  caller shaped) and `create_from` (`CREATE TABLE AS SELECT * FROM read_…`,
  taking the columns and types from the file, which is how a Parquet import
  avoids silently casting). `Format` is a closed enum of `Parquet` and `Csv`,
  never a caller's string, because the format reaches SQL as a keyword and a
  `&str` there would be the one hole the rules below cannot close. Twenty-nine
  tests in all, twenty-three of them over real files in a `tempfile::TempDir`.
  - **DuckDB fetches missing extensions by itself, and that had to be shut
    off.** This is the slice's most useful finding and it came from a probe that
    was meant to prove something duller. The claim under test was "without
    `features = ["parquet"]`, a Parquet `COPY` fails". It does not fail: a build
    without the feature exports Parquet happily, because DuckDB notices the
    missing extension and **fetches it from `extensions.duckdb.org` mid-query**.
    Measured: the export took **571 ms** instead of a few, `duckdb_extensions()`
    went from **one loaded extension to two**, `parquet` came back
    `installed = true`, and the program printed nothing.
    - So a crate that declares which extensions it *links* does not decide which
      extensions it *runs*. `Engine::in_memory` issues
      `SET autoinstall_known_extensions = false` and
      `SET autoload_known_extensions = false`, and both halves are needed: with
      only the first off, DuckDB still loads a copy already sitting in
      `~/.duckdb/extensions` from some other program's download — which is how
      this would have passed CI on a warm machine and failed on a cold one.
      Probed: disabling either line fails two tests.
    - **And then it locks the configuration, because the door had a handle on the
      inside.** The first version of this entry claimed that with the settings
      off "what this crate can do is exactly what it was compiled with". That was
      an overclaim and the measurement says so: a caller holding an engine can
      run `SET autoload_known_extensions = true` through `Engine::execute`, it
      **succeeds**, the value flips, and DuckDB is back to fetching extensions
      mid-query. "The settings are off" was a statement about what the
      constructor did, not about what the engine can do.
      `SET lock_configuration = true` is what makes it the second thing: measured,
      the reopening then fails and the value stays `false`.
    - **The lock costs every other runtime knob, which is why `Limits` exists.**
      A locked engine refuses a `memory_limit`, so `Engine::in_memory_with(Limits
      { memory_mib, threads })` applies the knobs worth having **before** the
      lock — and the order is itself probed: swapping the two calls fails two
      tests. `Limits` is a closed struct of **numbers** and not a
      `&[(&str, &str)]` of settings, because `autoload_known_extensions` is a
      setting name: the obvious shape would have handed the caller back the key to
      the door.
    - Six tests hold all of it. One asserts DuckDB's own
      `install_mode = 'STATICALLY_LINKED'` for `parquet`, so dropping the feature
      by accident fails the suite instead of quietly going online. One asserts
      both settings are off. One asks for `read_json_auto` — the `json`
      extension, which this crate does not link — and requires the query to
      **fail**, with reading a local CSV as the control that it is the extension
      that is missing and not the call. One requires the reopening to fail. One
      requires the limits to have taken *and* the lock to have happened after
      them. One asks for two **different** thread counts and requires each to come
      back, so the limit cannot be a default that happens to match.
    - This makes D6's boundary real a slice early. Whatever `httpfs` eventually
      costs, it will arrive as a feature and through the egress guard, rather
      than because a query asked nicely. `postgres` does not arrive at all: it is
      this lock that puts it out of scope, and D6 says so.
  - **The path is escaped, not refused.** `COPY … TO '<path>'` takes a literal
    and no bind parameter, so the path is concatenated and single quotes are
    **doubled** — SQL's own escape. Refusing would have been the easy answer and
    the wrong one: `/tmp/o'brien.parquet` is a legitimate filename, and a test
    writes to exactly that name and reads it back through DuckDB.
  - **Every scheme is refused, by one rule.** A path containing `://` is refused
    before anything is dialled or written, even though this slice enables neither
    `httpfs` nor `postgres` and DuckDB would fail on it anyway. The refusal is
    here so that enabling those features under D6 is a **new** door rather than
    an old one that quietly started opening — and a test asks
    `duckdb_extensions()` directly to prove the refusal is the guard's and not a
    missing extension's.
    - The first draft carried a list of prefixes — `s3://`, `gcs://`, `az://`,
      `file://` and eight more — and **a probe that disabled the whole list
      changed no test result**: every entry contains `://`, so the general rule
      was already doing all the work and the list was proving nothing. It was
      deleted. A list would also have to be kept current with whatever an
      extension adds, which is the opposite of what a refusal should depend on.
  - **A table name is validated *and* quoted.** Validation alone breaks a
    legitimate reserved word (`COPY order FROM …` is a syntax error); quoting
    alone accepts a name carrying a `"`. Both, with one schema qualifier allowed
    and each part checked on its own. The headline test exports, then imports
    into `events"; DROP TABLE users; --`, and asserts the refusal **and** that
    `users` still has its row.
  - **`Debug` prints no connection.** `Engine { .. }`, pinned by a test, so a
    data tool's logs do not start carrying handles.
  - **In-memory only, deliberately.** This slice opens no file-backed database:
    the `.duckdb` file an executor creates and owns belongs to D3, and attaching
    anything belongs to D5.

- **The read-only invariant (D5)** — `attach_read_only`, the only attach this
  crate offers, and `detach`. No mode parameter: "any store DuckDB did not create
  is attached `READ_ONLY`" is the invariant, and an `attach(path, alias, mode)`
  would have made it a default. Six tests.
  - **The invariant is a property of the API surface, not of the engine, and the
    measurement is why.** `SET lock_configuration = true` does not help here: a
    locked engine still accepts a plain `ATTACH 'other.duckdb' AS x`, and a write
    through it still lands on disk — measured. There is no DuckDB setting that
    forbids a writable attach while leaving `COPY` working. So the boundary
    cannot be a fence.
  - **`execute` is therefore `execute_raw`.** A caller who needs more than the
    typed operations is not blocked — they write `execute_raw`, and that word
    sits in their code where a reader will see it. ADR 0045 makes the same
    argument about egress: a guard with a supported override is a suggestion, and
    the honest alternative is a door that says what it is. The test suite's own
    fixture goes through that door, deliberately: the only way to *build* a
    foreign store to test against is to be a caller who stepped outside the
    invariant, which is exactly what the boundary describes.
  - **The headline test tries five different writes** — `INSERT`, `UPDATE`,
    `DELETE`, `CREATE TABLE`, `DROP TABLE` — against an attached foreign store,
    requires every one to be refused, and then re-reads the file from a fresh
    engine to prove the bytes on disk did not move. Probed: taking `READ_ONLY`
    out of the `ATTACH` kills it.
  - **A foreign store can be exported from**, which is where D5 meets D4 and why
    read-only is not the same as useless: the point of attaching somebody else's
    database is to get data out of it. One test does the whole trip —
    attach, `COPY TO` Parquet, read the Parquet back, check the value.
  - **An alias is one name, and that is a different rule from a table name.** The
    first draft used the table rule for both, and `a.b` passed it: DuckDB then
    answered `Parser Error: syntax error at or near "."`. A refusal, but DuckDB's
    and not ours — the shape of a guard that is really passing the buck. The
    alias rule is now the shared part rule and nothing else: an explicit
    `contains('.')` stood there until a probe disabled it and **no test changed
    its answer**, because the part rule allows `[A-Za-z0-9_]` only and therefore
    already refused a dot.
  - **A missing file is not checked for**, deliberately: `ATTACH … (READ_ONLY)`
    of a path that is not there already fails with DuckDB's own message naming
    the path, and a check beforehand would be a check that lies the moment the
    file is removed between the stat and the attach. A test asserts the message
    names the file.
  - **`detach` really lets go**, and that assertion exists because a probe
    found it missing: a `detach` that did nothing passed every other test here.
    After detaching, the name stops resolving.

- **The analytical read port (D2)** — the port in
  `crates/seiva-ports/src/analytics.rs`, the double in
  `crates/seiva-testing/src/analytics.rs`, and the adapter in
  `crates/seiva-duckdb/src/analytics.rs` behind the `analytics` feature. Twenty-
  eight tests: eight on the port, six on the double, fourteen on the adapter
  against a real DuckDB.
  - **A question is a name and its arguments, and the SQL lives in the
    adapter.** `Question::named("consumption").with("tenant", Value::Text(…))`,
    and `Analytics::over(engine).question("consumption", "SELECT …", &["tenant"])`
    on the other side. The application layer never spells a dialect, which is the
    coupling the port exists to prevent; the price is one line of infrastructure
    per question, and what it buys is a single place where every question can be
    made to obey D5 today and D6 later, rather than each use case obeying them on
    its honour.
  - **The argument names are checked against the ones the question declares, in
    order.** `?` placeholders bind positionally, so a caller who passes the right
    values under the wrong names would otherwise get a crookedly-bound answer
    rather than an error. Three cases are tested — a missing argument, an extra
    one, and a misspelt one — and each is refused with a message naming what the
    question takes and what it was asked with.
  - **An answer is rows of a small owned `Value`, with the column names
    alongside.** Eight variants and no more: `Null`, `Bool`, `Int`, `Float`,
    `Decimal { units, scale }`, `Text`, `Bytes`, `Instant`. The port carries no
    dependency at all — not `serde`, not `chrono`, not DuckDB — so an application
    crate that uses it links nothing new.
  - **Money survives, and that is the whole reason `Decimal` is a variant.** A
    decimal is carried as integer units and a scale on the way out *and* on the
    way in, never approximated into an `f64`. Reading matters; binding matters
    more, because a filter bound to 123.45000000000001 silently selects the wrong
    rows rather than visibly printing the wrong number.
    - **The first binding test did not actually prove it, and a probe said so.**
      Binding 12.34 as `units as f64 / 10^scale` changed no test result: that
      value survives the round trip through a double closely enough for DuckDB's
      comparison to match anyway. The test now asks for
      `123456789012345678.91`, whose nearest double is `123456789012345680`, and
      seats a neighbouring row one cent away — so an approximation that misses
      returns no row and an approximation that rounds returns the wrong tenant.
      The probe then kills it.
  - **A number too wide for the port fails instead of wrapping.** `UBIGINT`,
    `HUGEINT` and `UHUGEINT` collapse into `Int` **only when the value fits**;
    past that the question is refused, naming the column. A report that silently
    answers `i64::MAX` is worse than one that fails. Probed: `as i64` in place of
    the `try_from` kills the test.
  - **A type with no port shape is refused, not flattened.** Dates, times and the
    nested shapes (list, struct, map, array, union) have no `Value`, and a
    deployment that needs one casts in its own SQL where the choice of spelling is
    visible. The match also carries a catch-all that refuses, because
    `duckdb::types::Value` grows between releases and a type this adapter has
    never seen should become a refusal rather than a guess.
  - **An empty answer still carries its column names**, read from the statement
    when there is no row to read them from — a report cannot render an empty table
    without its headings. Probed: dropping that fallback kills the test.
  - **A ragged answer cannot be built.** `Answer::new` counts every row against
    the columns and refuses, naming the row and both widths. The constructor is
    the only way in, so no consumer has to defend against a short row.
  - **`Debug` prints the question names and never their SQL** or the engine. A
    deployment's statements are not secret, but a log line is not where they
    belong. Probed: adding the SQL to the `Debug` output kills the test.
  - **DuckDB's API is blocking, so each question runs on a blocking thread**, and
    the engine sits behind a `Mutex`. That is the honest shape rather than a
    missing optimisation: DuckDB is one reader-writer process, and a pool would
    only move the contention somewhere harder to see. `ask_blocking` is public
    beside the `async` port, and a test calls it with no runtime at all.
  - **The double names what it knows.** `ScriptedAnalytics` answers from a map of
    scripted answers, and an unscripted question is an **error listing the names
    it does have** — never an empty answer, which is the shape that turns a typo
    in a test into a passing assertion about nothing. It also records the
    question **before** the lookup, so the failing test can see what was asked.
    Both are probed: returning an empty answer, or recording afterwards, kills a
    test each. It needs no dependency and therefore no feature gate.
  - **The port reaches both of the other slices.** One test answers a question
    from a store attached read-only (D5), another from Parquet exported and
    re-imported through the bulk engine (D4) — so the three surfaces are shown
    to be one crate rather than three that happen to share a directory.

### Not built

ADR 0056 is built in part, and the `seiva-orm` family it renames — including the
`seiva-orm-sqlite` that D3 sits beside — does not exist yet, which sets D3's
order rather than blocking it. ADR 0045's guard exists and is what D6 calls.

The slices still to come:

- **The guarded destinations (D6).** `httpfs` behind its feature, every
  destination string through `EgressPolicy` first. **One decision already cut the
  slice in half and two measurements say the rest is not simply the next one**,
  and they are recorded here rather than discovered again:
  - **The Postgres half is gone, and the lock stays** — decided 2026-12-21, and
    the Decision above is amended rather than quietly reinterpreted. The
    measurement that forced it: no `postgres` feature exists in either manifest,
    so the only road there was the `INSTALL`/`LOAD` that D4 locked shut.
  - **`httpfs` implies a different build of the engine.** In both crates the
    feature pulls `bundled-cmake`, which swaps the `cc` amalgamation build for a
    **CMake** build of DuckDB and adds `pkg-config` and OpenSSL. The 24-minute,
    7.0 GB figure measured above is for the amalgamation; it does not describe
    this one.
  - **And it cannot be compiled on the development machine at all.** `cmake` is
    not installed there, so the feature can be neither built nor tested locally.
    `ubuntu-latest` carries cmake, so CI could — on top of a job that already
    takes about 32 minutes and already holds a 2 GiB cache entry against the
    repository's 10 GB budget.
  - Nothing is unguarded while this waits: the bulk engine refuses **every** path
    containing `://` today, so a remote destination is a refusal and not an
    unchecked dial.
- **The embedded executor (D3).** Last, because it is the surface that waits on
  ADR 0056's `seiva-orm` family to exist at all.
