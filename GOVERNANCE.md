# Governance

Who decides what in Seiva, and how a decision is recorded. This page exists so
that a team weighing Seiva can judge the project's shape without reading its
history, and so that the answer to "what if the maintainer disappears?" is a
document rather than a guess.

[CONTRIBUTING.md](CONTRIBUTING.md) covers how to send a change.
[SECURITY.md](SECURITY.md) covers vulnerabilities.

## Who maintains it

Seiva is maintained by **NgolaCloud**, which funds the work and runs the
framework in its own production services. The maintainer set is **small — one
person with commit rights today**. That is stated plainly because it is the
project's main risk, and a number a reader would otherwise have to infer from the
commit log.

What is in place against that risk:

- **Nothing merges unreviewed by a machine.** `main` is protected: a pull request
  is required, force-pushes and deletion are refused, and the rules apply to
  administrators too. The maintainer cannot push to `main` directly.
- **Every gate is in the repository, not in a person's head.** `cargo fmt`,
  clippy under `-D warnings`, the full test suite, the architecture fitness
  lint, `cargo deny`, the rustdoc gate, the measured MSRV job and
  `cargo-semver-checks` all run on every pull request. A new maintainer inherits
  the gates, not an oral tradition.
- **Decisions are written down before they are built.** See ADRs, below.
- **Dual MIT/Apache-2.0**, so the work can be carried on by anyone if NgolaCloud
  stops. No contributor licence agreement, no copyright assignment: contributors
  keep their copyright and license it under both.

Whether to add co-maintainers, and on what terms, is an open question for the
project owner. It is not settled here.

## How decisions are made

**Architecture Decision Records.** Anything that changes a boundary, a contract
or a pattern is written as an ADR in [`docs/adr/`](docs/adr/) *before* it is
built: the context, the decision, the alternatives refused and the consequences.
An ADR carries its status, its date and its deciders, and names the ADRs it
follows. When a decision changes, the ADR is **amended in place** — the amendment
is dated and kept above the original text, which stays readable — rather than
replaced by a document that hides what was decided before. Fifty of them record
how Seiva got its current shape.

The practical consequence for an adopter: when Seiva does something surprising,
there is usually a document saying why, and what was considered instead.

**Everything else** — a bug fix, a new adapter, a documentation change — needs no
ADR. Open a pull request.

**Where disagreement ends.** Discussion happens in the pull request, the issue or
the ADR. If it does not converge, the project owner decides, and the decision is
recorded in the ADR rather than only in the thread. This is not consensus
governance and does not pretend to be.

## What a contributor can expect

- A pull request gets a human response. There is no service-level promise
  attached to that, and with one maintainer there cannot honestly be one.
- A change that breaks a published API is accepted only with the
  `semver-breaking` label, an **Upgrading** entry in the changelog, and a minor
  version bump in the next release. See
  [Stability and compatibility](docs/stability.md).
- A change that adds a pattern, a boundary or a contract is asked for an ADR
  first. This is the most common reason a pull request is held: not the code, the
  missing decision record.
- Credit stays with the author: commits are not squashed into the maintainer's
  name.

## Scope

Seiva is the service, distribution and domain layer around a data source, for
backends. It is **backend only**. Requests to grow it into a frontend framework,
a general-purpose web toolkit or an ORM are refused by design:

- the ORM is a separate product ([DORM](https://github.com/ngolacloud/dorm)),
  optional and reached only through a gateway crate;
- the data layer is a choice the adopter makes, which is why no ORM may appear
  in the framework core.

## Changing this document

By pull request, like everything else. A change to how decisions are made is
itself an ADR.

---

*Part of the [Seiva documentation](docs/index.md).*
