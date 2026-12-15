# Security policy

Seiva is a backend framework for high-criticality systems. A flaw in it is a flaw
in everything built on it, so a report about one is welcome and is handled before
features.

## Reporting a vulnerability

**Do not open a public issue, pull request or discussion for a vulnerability.**

Use GitHub's private reporting: go to the repository's
[**Security** tab](https://github.com/ngolacloud/seiva/security/advisories/new)
and open a draft advisory. It reaches the maintainers and nobody else, and it
keeps the whole exchange, the fix and the eventual advisory in one place.

A report is most useful when it carries:

- the crate and version (`seiva-http 0.4.0`), or the commit;
- what an attacker gains, in one sentence;
- the smallest input or sequence that shows it — a failing test against
  `seiva-testing`'s in-memory doubles is ideal;
- whether it needs a particular feature, data layer or configuration.

A report in any other form is still read. A report of something that is not a
vulnerability is read too, and answered as a normal issue.

## What happens next

| Step | Target |
| --- | --- |
| Acknowledgement that the report arrived | 5 working days |
| First assessment: affected versions, severity, whether it is a vulnerability | 10 working days |
| Fix released, or a dated plan for one | 90 days from the assessment |

These are targets, not a contract. Seiva is maintained by a small team: if a step
is going to slip, the advisory thread says so rather than going quiet.

Coordinated disclosure is the default. The advisory is published once a fixed
version is on crates.io, crediting the reporter unless they ask otherwise, and a
RustSec advisory is filed for anything that reaches a published crate. If a
vulnerability is already being exploited, or is public elsewhere, the fix and the
advisory go out as soon as they are ready.

## What is in scope

In scope: every crate this repository publishes to crates.io, the `seiva` CLI,
and the code the scaffolder generates — a generated project that is insecure out
of the box is a framework defect, not a user error.

Also in scope, and worth saying plainly because a framework is judged on them:

- authentication and authorization that fail open, including a facade method
  reachable without the permission its `#[requires(...)]` declares;
- a module reading or writing another module's or another tenant's data
  (`Scoped<T>`, the RLS adapter, the `datasource` boundary);
- internal detail reaching a client through an error, a header or a log
  (OWASP API8);
- signature verification, token handling, or password hashing that accepts what
  it should refuse (`seiva-auth`, `seiva-webhooks`, `seiva-identity`);
- a default that is unsafe without the project doing anything wrong.

Out of scope: the example modules under `examples/` and `apps/` where they are
documented as demonstrations; a vulnerability in a dependency, which belongs to
that project (tell us anyway if Seiva's use of it makes the impact worse);
anything that needs the attacker to already control the machine the service runs
on; and findings from a scanner with no demonstrated impact.

## Supported versions

Pre-1.0, security fixes go to the latest minor line only. Today that is **0.4.x**;
earlier lines get no backports. [Stability and compatibility](docs/stability.md)
explains what the version number promises.

## Hardening Seiva already does

Reported as context for a report, not as a claim of completeness: deny-by-default
permission checks driven by the contract descriptor, object-level authorization
(`Scoped<T>`) checked by the compiler, Argon2id (PHC) password hashing, Standard
Webhooks signing and verification, RFC 9457 problems that never carry internal
detail, security headers and rate limiting on by default, a production-safety
guard in the configuration, and `cargo deny` over every lockfile in CI. The
`seiva-security-review` checklist in `.claude/skills/` is the OWASP API Top 10
pass applied to changes in the transport and auth crates.
