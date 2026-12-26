# ADR 0014 — Supply-chain audit of the excluded, DORM-coupled lockfiles

- Status: Accepted (amended 2026-12-15: the audit covers every lockfile outside the workspace, not only DORM's; see "Amendment")
- Date: 2026-11-05
- Deciders: NgolaCloud
- Follows: ADR 0004 (DORM gateway)

## Context

`cargo-deny` runs in CI over the workspace (default and all-features) — but the
workspace **excludes** the DORM-coupled crates (`seiva-data-dorm`,
`seiva-outbox-relay`, `seiva-rag-worker`, `seiva-mcp`, `apps/dorm-e2e`), so their
dependency trees — DORM's whole graph — are **never audited**. The brief (§9) is
explicit: "A análise default/all-features do workspace principal não cobre
automaticamente tudo"; extend the audit to the excluded lockfiles, record
exceptions with expiry, and never lower the policy to pass.

Auditing those lockfiles immediately surfaced three advisories the workspace
never saw, all in DORM's tree:

- **RUSTSEC-2022-0004** (vulnerability) and **RUSTSEC-2025-0025** (unmaintained):
  `rustc-serialize`, pulled transitively by `eui48` (MAC-address support in
  `postgres-types`). `eui48` uses it only for the MAC Decodable/Encodable codec,
  not the vulnerable untrusted-JSON parser, so the specific overflow is not
  reached here.
- **RUSTSEC-2025-0134** (unmaintained): `rustls-pemfile 2.x`, a thin wrapper
  pulled by `tokio-postgres-rustls` in DORM's TLS path. No known vulnerability.

The fix for all three lives in **DORM's** dependency tree, not Seiva.

## Decision

**Audit each excluded crate's lockfile for RustSec advisories in CI, with a
dedicated `deny.excluded.toml` whose only relaxations are three time-boxed,
reasoned exceptions pointing at DORM as the owner.**

- The token-gated `dorm-gateway` CI job (where DORM resolves) runs
  `cargo deny --config deny.excluded.toml check advisories` per excluded crate,
  after building/linting/testing them. A **new** advisory in DORM's tree now
  fails this gate instead of being invisible.
- `deny.excluded.toml` relaxes **nothing** globally: it is `advisories`-only
  (`yanked = "deny"`), and its `ignore` list names exactly the three advisories
  above, each with a reason, the pulling crate, the owner (DORM) and a review date
  (2026-02-28). The workspace `deny.toml` is untouched — the main gate keeps its
  full force; these crates never enter the workspace graph anyway.

## Consequences

**Positive.** DORM's tree is now audited for advisories in CI; the three known
issues are tracked debt (reasoned, dated, owned) rather than silent gaps; a
regression (a new CVE pulled by DORM) breaks the gate.

**Negative / cost.** Three ignores to re-review at the date, and to drop as DORM
updates (`eui48`/`rustc-serialize`, `rustls-pemfile`). The audit runs only when
`DORM_TOKEN` is configured (like the other DORM jobs); without it the excluded
crates are not built or audited at all — unchanged from before, but worth stating.

## Alternatives considered

- **Add the ignores to the workspace `deny.toml`.** Rejected: it muddies the main
  gate with exceptions for crates the workspace never pulls; a separate
  advisories-only config keeps the main policy pristine and the DORM debt explicit.
- **Run the full `check` (licenses + bans) on the excluded crates.** Deferred:
  §9's priority is the RustSec/CVE gate; DORM's large tree would need its own
  license allow-list curation, a separate follow-up. Advisories first.
- **Ignore the advisories without a config / silently.** Rejected outright by §9
  ("Ausência de advisory não prova segurança", exceptions need expiry).

## Amendment (2026-12-15): the audit covers every lockfile outside the workspace

The Decision above closed the DORM-coupled lockfiles. The mandate it quotes — §9's
"extend the audit to the excluded lockfiles" — is plural, and a measurement on
2026-12-15 found it was executed for one group only. Of the **22** `Cargo.lock`
files tracked in this repository, **13 were audited** (the workspace itself under
`deny.toml`, the five crates whose own job runs the full `check`, and the seven in
this ADR's `dorm-gateway` loop) and **nine were not**: the seven benchmark
lockfiles and the two non-DORM data adapters, `seiva-data-sqlx` and
`seiva-data-seaorm`. **`seiva-data-sqlx` is published on crates.io** — it is one of
the 35 crates released at 0.4.0 — and its dependency tree had no advisory gate
anywhere.

What the gap cost, measured rather than assumed. Auditing the nine surfaced four
advisories this repository's own gates could not see, and **only one of the four
had a Dependabot alert**:

| Advisory | Package | Pulled by | Alert? |
| --- | --- | --- | --- |
| RUSTSEC-2026-0594 (CVE-2026-140014) | `cookie 0.16.2` | `actix-web 4.22.0` (`^0.16`) | yes |
| RUSTSEC-2026-0258 (DoS, empty DATA frames) | `h2 0.3.27` | `actix-http 3.22.4` (`^0.3.27`) | **no** |
| RUSTSEC-2024-0449 (unmaintained) | `unsafe-libyaml 0.2.11` | `serde_yaml_ng 0.10.0` (loco) | **no** |
| RUSTSEC-2026-0543 (unmaintained) | `chrono 0.4.45` | `loco-rs`/`loco-gen 1.4.0` | **no** |

The fourth took a second measurement to see, and the reason is worth recording: the
first pass ran `cargo deny --config deny.toml` against these lockfiles, and
`deny.toml` already ignores the chrono advisory for its own, unrelated reason — the
optional kafka backend. Borrowing a policy borrowed its exceptions, and the finding
stayed hidden until the gate was run with the config it actually ships with. A gate
is only measured once it runs the command it will run in CI.

The h2 denial of service is the case that settles the question: the two scanners
have complementary blind spots. GHSA-only advisories are invisible to
`cargo-deny` (`seiva-identity`'s `jsonwebtoken` bump, 0.4.0, is the mirror image),
and a RustSec advisory in a lockfile nobody audits is invisible to both. Neither
tool is a substitute for the other.

The two adapters measured **clean** (`rc 0`) under the strict workspace policy, so
the gate costs them nothing but keeps a regression from landing silently.

**The extension.** `cargo deny ... check advisories` now also runs:

- **per adapter, in the `adapters` job that owns it**, with a per-adapter config:
  `seiva-data-dorm` keeps `deny.excluded.toml` (DORM's tree *is* the debt tracked
  there), while `seiva-data-sqlx` and `seiva-data-seaorm` take the strict
  workspace `deny.toml`. The gate belongs to the job that owns the adapter:
  leaning on `dorm-gateway` to cover one of the three is how this gap opened.
- **over the seven benchmark lockfiles, in the `audit` job**, which already has
  `cargo-deny` installed, with a new `deny.benchmarks.toml`. Its four ignores
  follow this ADR's own exceptions policy — pulling crate, owner, review date —
  and each carries the **proof** that the fix is unreachable here:
  `cargo update --precise` is refused for `cookie` (`actix-web` requires `^0.16`)
  and for `h2` (`actix-http` requires `^0.3.27`), and `unsafe-libyaml` has
  `patched = []`, so no release fixes it. The benchmark projects are fixtures:
  never published, never run in production, each serving one JSON route.

Licences and bans stay out of scope for the benchmarks, for the reason this ADR
already gave for DORM's tree: a third-party framework this repository does not
ship would need its own allow-list curation. Advisories first.

## Amendment (2026-12-26) — DORM's tree is gone

ADR 0063 removed the crates that depended on DORM, and `deny.excluded.toml` with its four exceptions.
Every crate outside the workspace is now checked with the strict `deny.toml`, by the job that builds it.
The benchmarks keep `deny.benchmarks.toml`.
