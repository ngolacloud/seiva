# ADR 0056 — Seiva is a cloud-native platform framework: the ORM becomes native (`seiva-orm`), the crate boundary is redrawn, and git is a first-class component

- Status: Accepted (2026-12-16; built in part — see "Implementation status")
- Date: 2026-12-16
- Deciders: NgolaCloud
- Supersedes: ADR 0030 (the pluggable data layer)
- Amended by: [ADR 0061](0061-four-published-crates.md) (2026-12-23; the ORM and the git adapter as features, not published crates), [ADR 0062](0062-one-persistence-contract.md) (2026-12-26; independence from the ORM is a property of the product again), [ADR 0063](0063-native-orm-over-sqlx.md) (2026-12-26; D1: the ORM is a module over sqlx)
- Follows: ADR 0004 (the DORM data-layer gateway), ADR 0055 (the project schema, independent of the ORM)

## Context

Seiva is the base NgolaCloud is built on. That makes it a **platform** framework, not
only a service framework: what it hands a team has to be enough to run resilient,
idempotent, secure and fast systems, and it has to be enough on the first day.

ADR 0030 promised a pluggable data layer with three first-class adapters. Measured on
2026-12-16, the promise and the artefact disagree, and the disagreement falls on the
user:

| what was measured | number |
| --- | --- |
| Seiva crates / lines | 44 / 67 899 |
| DORM crates / lines / tests | 16 / 33 951 / 426 |
| the two codebases, merged | 60 crates / 101 850 lines |
| lines in the zone where both do the same work | ~24 000 |
| DORM lines with no Seiva counterpart at all | 22 187 |
| adapters ADR 0030 calls first-class that a stranger can install | 1 of 3 |

Three facts decide this ADR, and each is a measurement, not an opinion.

**The first ten minutes are broken for every layer, not just one.** `seiva db` — all
nine subcommands, step 3 of the workflow the CLI itself prints — delegates to an
external binary chosen by the layer: `sqlx` for the current default, `sea-orm-cli`, or
`dorm`. On a clean machine step 3 therefore fails whatever the team picked, each with
its own install hint. ADR 0030's amendment of 2026-12-08 moved the scaffold default to
**sqlx** and marked DORM **experimental**, so this is not a DORM problem that a default
change already solved — it is the shape of the command. And the DORM adapter
(`seiva-data-dorm`) is `publish = false` on top of that, so the batteries-included path
cannot be installed at all.

**Two of Seiva's crates are a border, not a feature.** `seiva-mcp` exists to wrap
`dorm_mcp::handle_message` in HTTP and auth; `seiva db` exists to invoke `dorm`. Delete
the repository boundary and both shrink to nothing.

**The schema already belongs to Seiva.** ADR 0055 settled on 2026-12-14 that
`schema/<project>.schema` is Seiva's descriptor and the ORM merely consumes it. The ORM
is the last piece still outside the house whose key is already inside it.

## Decision

**DORM becomes Seiva's native ORM, renamed `seiva-orm`. Seiva's crate graph is redrawn
around a no-I/O `seiva-core`, a published satellite ring, and a non-crate rim of
binaries and fixtures. The monolith-first / service-by-composition philosophy is kept
and its command is renamed to say what it does. Git becomes a first-class port,
`seiva-git`. No feature counts as delivered until one living project uses it.**

### D1 — The ORM becomes native: the `seiva-orm` family

Every DORM crate lands in one of three places. Nothing is dropped without a line saying
so.

| DORM crate | becomes | why |
| --- | --- | --- |
| `dorm-core` | `seiva-orm` | the ORM itself; 11 695 lines, 111 tests |
| `dorm-derive` | `seiva-orm-derive` | `#[derive(Model)]` |
| `dorm-schema` | `seiva-orm-schema` | the `.schema` parser and generator ADR 0055 already owns |
| `dorm-migrations` | `seiva-orm-migrations` | migration generation and the versioned migrator |
| `dorm-sqlite` | `seiva-orm-sqlite` | the SQLite executor |
| `dorm-eventstore` | `seiva-eventstore` | event sourcing; Seiva has none today |
| `dorm-outbox` | `seiva-orm-outbox` | the outbox **store**; `seiva-outbox-relay` stays the relay |
| `dorm-jobs` | a **backend** behind `seiva-jobs` | a claim with `SKIP LOCKED`, backoff and dead-letter — but **no lease recovery**; see the correction below |
| `dorm-rag` | folds into `seiva-rag` | both index pgvector; DORM's chunker and embedder win |
| `dorm-mcp` | folds into `seiva-mcp-server` | the wrapper disappears with the border |
| `dorm-messaging` | folds into `seiva-messaging` | one CloudEvents envelope, not two |
| `dorm-cli` | folds into `seiva-cli` | one binary; `seiva db` stops shelling out |
| `dorm-studio` | folds into `seiva-console-admin` | one browser view of the data |
| `dorm-models` | `examples/` fixtures | example models, never a published crate |
| `dorm-shell` | `apps/seiva-shell` | a REPL binary, not a library |
| `dorm-example` | deleted | superseded by D6's living project |

`DELONIX_ORM_DSN` is read by the published `dorm-core`, so it stays accepted for one
minor version and `SEIVA_ORM_DSN` becomes the name the documentation teaches.

**Correction to this table, measured 2026-12-16 by reading the SQL.** The row above
first read "it **is** ADR 0034, built: SKIP LOCKED, expiring leases, backoff,
dead-letter". Two of those four are wrong, and the error mattered: it was the reason
to rename the crate rather than fold it behind a port.

`dorm-jobs` is 335 lines with one `live` test that needs a DSN and **no consumer
anywhere in the dorm tree**. It does claim with `FOR UPDATE SKIP LOCKED`, spend the
attempt at claim time, back off, and dead-letter on `attempts >= max_attempts`. But:

- **There are no expiring leases.** `dequeue` selects only `state = 'pending'`, and
  `locked_at` is written by `dequeue` and read **nowhere** — it appears in the DDL and
  in that one write, and in no `WHERE`. A worker that dies mid-handle leaves its job
  `running` for ever. ADR 0034's property is "at-least-once, never stuck"; this is stuck.
- **The damage outlives the job.** The partial unique index covers
  `state IN ('pending', 'running')`, so a job wedged in `running` **permanently blocks
  every future enqueue under the same `unique_key`**. One crashed worker silently
  poisons that key for the life of the database.
- **There is no fencing.** `complete(id)` and `fail(id)` key on the id alone and never
  check `locked_by`.
- `acquire_lease`/`release_lease` is a **named** lease — a leader mutex in its own table
  — not a per-job visibility timeout. The name is what invited the mistake.

So `dorm-jobs` is a **backend candidate** for the `seiva-jobs` port, not a replacement
for it, and the stuck-job defect is work this ADR inherits rather than avoids.

### D2 — What `seiva-core` is, and the rule that keeps it honest

`seiva-core` is the nucleus a module's **domain** may name: the ports, the wire-contract
types, and the cross-cutting values (ids, tenant, principal, clock, error). Nothing else.

**The rule, stated so a fitness function can check it:** a crate belongs to `seiva-core`
only if its dependency tree reaches no runtime, no transport and no driver — no `tokio`,
`axum`, `hyper`, `reqwest`, `sqlx` or database client — and it performs no I/O. `seiva
lint` fails a core crate whose tree reaches one, the same way ADR 0030's gate failed a
pure layer that named an ORM. The gate survives this ADR; only its subject changes.

Everything that touches the world is a **satellite**: transport (`seiva-http`,
`seiva-grpc`, `seiva-realtime`), data (`seiva-orm*`), trust (`seiva-identity`,
`seiva-auth*`, `seiva-kms`), and the rest. A satellite may depend on the core; the core
may depend on no satellite.

### D3 — What is a crate, and what is deliberately not

A crate is anything an application can depend on at compile time. A binary, a fixture
and an example are not crates, and keeping them out of `crates/` is what stops the
accident this ADR is correcting.

**Two publication rules, both gateable:** a published crate may not depend on a path
that is `publish = false`, and may not depend on a git revision. `seiva-data-dorm` broke
neither and was still marked unpublishable by hand — which is exactly why the rule has
to be a gate and not a habit.

### D4 — The verb: `seiva service add`, not `seiva module split`

`seiva module split` names a division that does not happen, and the command's own help
has to spend a sentence undoing the word: *"this adds a deployment shape, it moves no
code"*. The module still runs in the monolith; what appears is `apps/<name>-service` and
a datasource. The tree already contains the better name — `seiva generate service` is
today an alias of `split`.

So the canonical pair becomes **`seiva service add <module>`** and **`seiva service
remove <module>`**: a noun for the thing created and verbs that match what happens on
disk. `module split` and `module merge` keep working as deprecated aliases for one minor
version, and `generate service` stays the natural shorthand. The philosophy does not
move an inch — modular monolith first, services by composition — only the word stops
lying about it.

### D5 — `seiva-git`: git as a port, not as a shell-out

A platform framework writes repositories: a scaffold wants its first commit, GitOps
wants rendered manifests committed, a migration wants provenance, and NgolaCloud will
want a repository per application. Doing that by spawning `git` makes every one of those
paths untestable.

`seiva-git` is therefore a **port** in `seiva-core` — `init`, `commit`, `branch`, `tag`,
`diff`, `push` over a repository handle — with a library adapter satellite
(`seiva-git-gix`) and an in-memory double in `seiva-testing`, like every other port
since ADR 0002. The CLI consumes the port instead of a subprocess, so scaffolding and
GitOps become unit-testable.

### D6 — The live proof: one project that uses everything

A feature is not delivered when its crate compiles; it is delivered when a running
project uses it. This ADR creates **`examples/ngolacloud-mini`**: one Seiva project that
exercises every capability the framework claims — modules, the ORM and a migration, the
outbox and the relay, jobs, events, webhooks, realtime, identity and authorization, the
KMS, RAG, MCP, observability, and one module served on its own through D4's command.

```
seiva new ngolacloud-mini
seiva service add orders        # D4: the monolith keeps running
```

CI builds it and runs it, and the rule that gives it teeth is this: **a new capability
must appear in `examples/ngolacloud-mini` in the same pull request that adds it.** It is
the adoption canary's sibling — the canary proves the first ten minutes from crates.io,
this proves the whole surface from the tree.

## Consequences

The project doubles in size: 60 crates and ~102 000 lines under one version, one CI and
one release. That is the price of the first ten minutes working, and it is paid once.

ADR 0030 is superseded, not amended: its promise of ORM-agnosticism as a *product
property* is withdrawn, and with it the 2026-12-08 amendment that had just made sqlx the
scaffold default and DORM experimental — eight days old, and reversed here deliberately
rather than by omission. The ports remain and the sqlx adapter remains published, so a
team that brings its own query layer is still served — but Seiva now ships an ORM, says
so, and stops presenting a default that cannot be installed.

ADR 0034 is **not** superseded by `dorm-jobs` — see D1's correction; ADR 0004's gateway
becomes an internal seam rather than a repository border. Both need their own status
entry, not a silent redefinition.

DORM's own 62 ADRs do not travel. Their decisions that still bind become ADRs here, by
number, and the rest are archived with the repository.

## Implementation status (measured 2026-12-16, replacing the earlier entry)

**D3's two publication rules are built as a gate. Nothing else in this Decision
is.** That order is deliberate: moving 33 951 lines across sixteen crates without
a gate on the crate boundary is how the accident this ADR corrects happened the
first time.

### Built

- **The D3 publication gate** — `check_publication_rules` in `cargo-seiva`, with
  `crates/cargo-seiva/tests/publication_rules.rs` running it over all forty-six
  crates on every CI run. A published crate may not depend on a `publish = false`
  path, nor on a git revision. Today's tree passes both; `seiva-mcp` and
  `seiva-rag-worker` do depend on `dorm` by git revision and are themselves
  `publish = false`, so they are correctly clean — which is exactly the ADR's
  point about `seiva-data-dorm` being marked by hand.
- **The gate has a fixture that distinguishes**, not only a clean tree: a
  hand-built workspace carrying each violation plus the two shapes that must not
  be flagged (an unpublishable crate, which may depend on anything, and a
  published crate whose *dev*-dependency is unpublishable, which `cargo publish`
  does not mind). Without it the test would prove only that today is clean, which
  a function returning an empty list also proves.
- **An unresolvable path is reported, not skipped.** A gate that silently ignores
  what it cannot resolve stops working the first time a directory moves.
- **A measured correction to D1**, above: `dorm-jobs` has no lease recovery, so it
  is a backend candidate for the `seiva-jobs` port (ADR 0034, built 2026-12-16)
  rather than a replacement for it.

- **D4 — the verb (2026-12-17).** `seiva service add <module>` and `seiva service
  remove <module>` are the canonical pair. `module split` / `module merge` keep
  working for one minor version and print a deprecation notice **on stderr**,
  naming the replacement and this ADR; `generate service` stays the shorthand, as
  D4 says it should. Three things are proved through the real binary:
  - **The new spelling does what the old one did, byte for byte on disk.** Two
    fresh projects, one run through each spelling, are compared file by file and
    content by content — not by the parts a test remembered to look at. The
    round trip (`add` then `remove`) returns the project to exactly where it
    started, residue included.
  - **The notice is on stderr and stdout is unchanged.** A deprecation notice on
    stdout would break every script that pipes the command's output: a breaking
    change wearing the word "deprecated". The test compares both streams of both
    spellings.
  - **The help stops undoing its own word.** The ADR's complaint was that the
    help had to spend a sentence saying "this adds a deployment shape, it moves
    no code". `seiva service add --help` no longer contains that retraction, and
    no longer needs the word "split" at all, while still telling the reader the
    module keeps serving in the monolith — as information rather than as a
    correction.

  A gate came with it, because a deprecated command that still works is a
  deprecation nobody notices: `docs_teach_the_living_verb` fails if a
  reader-facing page teaches a retired spelling. Twelve pages did, in both
  languages, and now do not. A line that *says* the spelling is deprecated is not
  an offence — so the CLI reference can document the deprecation on the page most
  likely to drift, instead of being exempted wholesale — and a unit test with
  fixtures on both sides keeps that exemption narrow. `audits/` and `releases/`
  are deliberately **not** exempt: the gate refuses an exemption nobody is using,
  so adding one "for safety" fails rather than quietly covering pages nobody
  checks.
- **D2 — the rule became a property (2026-12-21).** The status entry above used
  to say the gate's forbidden set was "a list of names rather than a property: a
  crate that performs I/O through something not on the list passes". That is
  closed, by two rules that are red by default where the denylist was green:
  - **`CORE_ALLOWED` — everything the core reaches is vetted.** A dependency that
    is on no list is a **violation**, so an arrival in the core's tree is a
    decision somebody makes in a diff rather than a resolution that happens.
    `CORE_FORBIDDEN` stays, because it says *why* in categories a reader
    recognises and gives the better message when the answer really is a runtime;
    the two run together. The first run measured four crates the hand list never
    mentioned and `cargo tree --all-features` does not show, all through
    `tracing`'s optional edges: `log`, `valuable`, `portable-atomic` and
    `critical-section`. Each is in the list now **with the reason it is pure**,
    which is the artefact the denylist could never produce.
  - **`CORE_FORBIDDEN_IN_SOURCE` — and it performs no I/O.** D2 says that as a
    separate clause from the tree, and an allowlist structurally cannot see it:
    `std` appears in no dependency graph ever written, so a crate with an empty
    `[dependencies]` can open a file and every graph rule reports it green. A
    test fixture proves exactly that shape — both graph rules pass it, the source
    rule catches it on the line that opens the file. A comment that *names*
    `std::fs` to say the crate does not use it is not an offence, and the
    exemption is narrow: a comment at the end of a line that opens a file exempts
    nothing. A satellite may open whatever it likes; that is what a satellite is
    for.

  One walk serves both rules and the denylist, so three rules cannot quietly
  disagree about what "its dependency tree" means — and it still starts from the
  **manifest** rather than the lockfile, because `Cargo.lock` has no column for a
  dev-dependency and starting there reports `seiva-git → tokio` through
  `#[tokio::test]`, the false positive that gets a gate switched off. Nine probes
  kill nine assertions, among them: vetting `nix` makes the test that says the
  denylist is green and the allowlist red go green on both; descending past a
  report turns one arrival into four; and seeding the walk from the lockfile
  brings the dev-dependency false positive straight back.
- **D5 — the port and the double (2026-12-17).** `crates/seiva-git`:
  `GitRepo` with `init`, `stage`, `remove`, `commit`, `branch`, `tag`, `diff`
  and `push`, object-safe, plus the in-memory repository behind a `testing`
  feature that is off by default. It links no git library and spawns no process.
  D5 places the port in `seiva-core`; that crate does not exist yet (D2) and
  every port here lives beside its own contract (`JobQueue` in `seiva-jobs`,
  `Mailer` in `seiva-mail`), so it lands in its own crate and moves the day
  `seiva-core` is assembled.

  Three properties carry it, and a probe kills each:
  - **A credential never reaches a rendering.** A push URL is routinely
    `https://x-access-token:ghp_…@host/org/repo`. `Remote` splits the userinfo
    off at construction: the stored URL carries none of it, `Display` and a
    hand-written `Debug` print the user with the secret as `***`, and the secret
    is reachable only through `Remote::credential`, by name. `PushRejected` — the
    error a CI job is most likely to log whole — renders through that same
    `Display`. Deriving `Debug` instead fails three tests. The in-memory double
    records the credential-free URL, because a double that stored the
    authenticated one would put the token in a test's own failure output.
  - **A name git would refuse is refused here, by the rule that refused it.**
    `check_ref_name` enforces git's own rules for a single component, and a
    leading `-` has its **own** variant rather than being reported as a forbidden
    character: anything that ever shells out reads `--force` as an option, so
    validating here is also what stops a future subprocess adapter from turning a
    branch name into a flag. The rule travels to the caller through
    `GitError::BadRefName`'s `source`.
  - **The refusals a caller can get wrong are refusals.** No second `init` (a
    second one is nearly always a loop that did not notice the first succeeded),
    no empty commit, no commit without an author, no moved tag — moving one is
    how a release that was tested becomes a release that was not — and a push of
    a branch that does not exist is refused before the network.

  Two things the measurement found while writing it:
  - **`Diff::removed` was a field nothing could fill.** The port had no verb that
    removes, so a GitOps writer whose rendered manifest disappeared had no way to
    say so: a framework that can only add files turns a deleted resource into a
    resource nobody deletes. `remove` exists because the test for `Diff` could
    not be made to pass without it.
  - **"Staged" is not "different".** Staging a file with the content it already
    has stages nothing, and a framework that turned that into a commit would fill
    a history with records of no change. The double computes the diff and refuses
    the commit.

- **D2 — the rule, as a gate, before the crate (2026-12-17).**
  `check_core_layer` in `cargo-seiva`, with
  `crates/cargo-seiva/tests/core_layer_stays_pure.rs` running it over every
  workspace member and the resolved lockfile on each CI run. A crate declares its
  own side of the line with `[package.metadata.seiva] layer = "core"` or
  `"satellite"`; the gate then refuses four things: a core crate whose dependency
  tree reaches a runtime, a transport or a driver (`tokio`, `axum`, `hyper`,
  `reqwest`, `sqlx`, `sea-orm`, a database client — sixteen names), a core crate
  that depends on a declared satellite, a misspelled `layer` value, and **an
  empty core**.

  That last one answers the objection this ADR raised against writing the gate at
  all — "a fitness function over an empty set is a no-op, and would be a worse one
  than no gate, because it reports green". An empty set is a *violation* here, so
  the no-op cannot happen quietly; and the nucleus does not have to wait for a
  directory, because a declaration is enough to judge. `seiva-ports`,
  `seiva-contract` and `seiva-git` declare themselves core today, and the gate
  names them in an assertion, so undeclaring a crate to turn a red build green
  fails too.

  Three things the measurement decided:
  - **Membership is declared, not derived — because the two disagree.**
    Twenty-one crates in this workspace already satisfy the *rule*, among them
    `seiva-identity`, `seiva-auth`, `seiva-oauth` and `seiva-scim`, while D2's own
    *taxonomy* puts trust in the satellites and says of the core "Nothing else".
    The rule and the taxonomy do not pick the same set. **Where the boundary
    actually falls is a maintainer's call**; the gate holds whatever was declared
    and refuses to invent it.
  - **The walk starts at the manifest, never at the lockfile entry.** `Cargo.lock`
    records a workspace member's *dev*-dependencies beside its real ones, so a
    traversal seeded from the lock made `seiva-git` "reach `tokio`" through its
    own test runner. Normal and build dependencies count, optional ones included;
    dev ones do not. Past the first hop an external crate is walked through the
    resolved graph, which is the only way a transitive `tokio` three crates down
    is seen at all.
  - **The report names the path.** `fake-core → fake-middle → tokio`, not "this
    crate is impure": a violation a reader cannot act on gets exempted rather than
    fixed. Eleven probes each kill at least two tests, and two of them were killed
    only after the fixtures grew a hop that crosses into the lockfile — the
    original tests walked workspace members only, and so proved neither that the
    lock was read nor that a versioned entry (`"tokio 1.49.0"`, which 224 of this
    lockfile's entries look like) has its version stripped before comparison.

### Not built

- **D1 — nothing has moved.** No `seiva-orm`, no `seiva-orm-derive`, no
  `seiva-orm-schema`; `seiva db` still shells out to an external binary for every
  data layer, so step 3 of the CLI's own printed workflow still fails on a clean
  machine. `SEIVA_ORM_DSN` is not read anywhere.
- **D2 — `seiva-core` the crate does not exist.** The rule is enforced (see
  Built), but over crates that declare themselves rather than over one umbrella
  crate, and the three that declare it are a nucleus by statement, not by
  assembly. Nothing yet moves `seiva-ports`, `seiva-contract` and the `GitRepo`
  port into a single `seiva-core`. *(Two earlier objections are now answered
  rather than waited out: the "fitness function over an empty set" — an empty
  core is itself a violation — and "a list of names rather than a property", see
  Built.)*
- **D4 — the verb has not changed.** *(Closed 2026-12-17; see Built above.)*
- **D5 — no adapter.** The port and the double exist (see Built); `seiva-git-gix`
  does not, and neither does the CLI's switch from subprocess to port. Until the
  adapter lands, the port makes the *callers* testable and writes no repository.

  **The dependency decision is now measured rather than deferred** (2026-12-21,
  `gix` 0.91.0, `cargo tree --edges normal` over a scratch crate outside this
  workspace). The three things the entry above asked about:

  | | measured |
  | --- | --- |
  | Licence | `MIT OR Apache-2.0`, like Seiva itself |
  | MSRV | **1.95**, against this workspace's **1.88** |
  | Weight | depends entirely on the features, below |

  | `gix` features | crates in the normal closure | what arrives |
  | --- | --- | --- |
  | `default-features = false` | **83** | nothing heavy, and no TLS |
  | default | 127 | `uluru`, which is **MPL-2.0** |
  | `blocking-network-client` | 101 | ssh and `git://`; still no TLS stack |
  | `blocking-http-transport-reqwest-rust-tls` | **174** | `tokio`, `hyper`, `reqwest`, `rustls`, `aws-lc-rs` |

  Three consequences follow from that table, and none of them is a preference:

  - **The adapter is an excluded crate with its own CI job**, for two independent
    reasons. MSRV 1.95 is above the workspace's 1.88 — exactly the
    `seiva-auth-webauthn` precedent, which is excluded *because* `webauthn-rs`
    asks 1.89 — and the https transport links `reqwest` and `rustls`, which is
    exactly why `seiva-llm-reqwest`, `seiva-mail-smtp` and
    `webhook-delivery-e2e` are excluded. Either reason alone decides it.
  - **`push` over https is its own feature, not part of the adapter.** The local
    verbs — `init`, `stage`, `remove`, `commit`, `branch`, `tag`, `diff` — cost
    83 crates and no TLS at all. Letting the transport in by default would
    double the tree and put a TLS stack behind a crate whose job is to write a
    commit.
  - **`default-features = false` is not an optimisation, it is the licence
    answer.** `uluru` (MPL-2.0) arrives only through `gix-pack`'s
    `pack-cache-lru-static`, which the default features turn on. `deny.toml`
    allows MPL-2.0 per crate for the WebAuthn stack and for nothing else; with
    the default features off, no new exception is needed. A performance cache
    worth a licence exception is a trade somebody should make on purpose, and
    this records that nobody has.

  What is still a decision and not a measurement: whether `push` ships at all in
  the first slice, or whether the CLI keeps shelling out for that one verb while
  the local verbs go through the port.
- **D6 — `examples/ngolacloud-mini` does not exist**, and neither does the gate
  that would require a new capability to appear in it. The three slices merged
  today (ADR 0038, 0034, 0036) each shipped without touching it, which is the rule
  this ADR will apply retroactively.

The status is **Accepted (2026-12-16; built in part — see "Implementation
status")**.
